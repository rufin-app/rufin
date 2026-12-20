import { loadIntegrations, openIntegrationPage } from "./integrations.js";
import { openPreferences, showRatingWrites, showSettings } from "./preferences.js";
import { tr } from "./ui.js";
import { api, state } from "./connection.js";

import { navigate, reopen } from "./library.js";

import { $, button, clearSticky, el, icon, notice, openPopup, run, setSticky } from "./ui.js";
import { bindSuggestions } from "./suggestions.js";

let sources = [];
// The app-wide rating switches the sources follow, as core words them.
let ratings = null;

let libraries = [];
// The offline row of the selected source: {on, cause, subtitle, label}.
let offline = { on: false, label: "" };

let unavailableFolders = [];

function updateSources(configured) {
  sources = configured.sources;
  ratings = configured.ratings;
  // Says once which Local folder cannot be read; the host's own window chooses it again.
  const lost = configured.unavailable_folders || [];
  for (const folder of lost)
    if (!unavailableFolders.includes(folder)) notice(tr("Music folder is unavailable: {folder}", { folder }));
  unavailableFolders = lost;
  if (!sources.some((item) => item.id === state.source))
    state.source = configured.selected || sources[0]?.id || "";
  libraries = configured.libraries || [];
  state.selectedLibrary = configured.library || null;
  offline = configured.offline || offline;
  markSource();
  showRatingWrites();
}

// Marks the source button while the server of the page's source does not answer, and shows
// the offline icon, its title saying why, while pages keep to what plays here.
function markSource() {
  const unreachable = sources.some((item) => item.id === state.source && item.unreachable);
  const button = $("source-menu-button");
  button.classList.toggle("source-unreachable", unreachable);
  button.replaceChildren(icon(offline.on ? "rufin-airplane-mode-symbolic" : "rufin-library-symbolic"));
  button.title = offline.on ? offline.label : unreachable ? tr("Server is unreachable") : tr("Select Source");
}

// What an empty page says while pages show only what plays here, or "".
const offlineEmpty = () => offline.empty || "";

// Switches the offline row: on turns offline on; off ends it, or shows the library whole while
// the server doesn't answer.
async function toggleOffline() {
  await api("/sources/offline", "POST", { enabled: !offline.on });
  updateSources(await api("/sources"));
}

// A source's icon: its kind's.
function sourceIcon(kind) {
  if (kind === "local") {
    const node = icon("rufin-symbolic");
    node.classList.add("source-icon");
    return node;
  }
  if (kind === "peer" || kind === "plugin" || kind === "service") {
    const node = icon(kind === "peer" ? "rufin-phonelink-symbolic" : "rufin-insert-object-symbolic");
    node.classList.add("source-icon");
    return node;
  }
  if (
    ![
      "jellyfin",
      "emby",
      "plex",
      "navidrome",
      "subsonic",
      "webdav",
      "smb",
    ].includes(kind)
  )
    return icon("rufin-network-server-symbolic");
  const image = el("img", "source-icon");
  image.alt = "";
  image.src = `/source-icons/${kind}`;
  return image;
}

let previousOperation = "";
let previousSource = null;
let shownFraction = 0;
function showSourceProgress(value) {
  for (const output of document.querySelectorAll("[data-cache-progress]")) {
    const stage = output.dataset.cacheProgress;
    output.hidden = value.state !== "downloading" || value.progress.stage !== stage;
    if (!output.hidden) output.textContent = value.text;
  }
  const loading = ["adding", "switching", "refreshing"].includes(value.state);
  libraryProgress = loading ? value.progress : null;
  libraryText = loading ? value.text : "";
  showFirstLibrary();
  // As GTK: work on the library shows in the toast until it ends, its bar never going back
  // within a stage; the first run's dialog shows the first library's own, and caching artwork
  // and lyrics shows on the storage settings.
  const welcoming = $("welcome-dialog").open && !$("welcome-setup").hidden;
  if (loading && !welcoming) {
    const { stage, completed, total } = value.progress;
    let fraction = null;
    if (total > 0) {
      const next = Math.min(completed, total) / total;
      const continues = previousSource?.state === value.state && previousSource.progress.stage === stage;
      fraction = shownFraction = continues ? Math.max(shownFraction, next) : next;
    }
    setSticky("source-progress", { title: value.text, progress: fraction });
  } else clearSticky("source-progress");
  previousSource = value;
  // A failed add shows in its form.
  if (value.state === "failed" && !value.add_form) notice(value.message);
  if (
    value.state === "idle" &&
    previousOperation &&
    previousOperation !== "idle" &&
    previousOperation !== "downloading"
  )
    run(async () => updateSources(await api("/sources")));
  previousOperation = value.state;
}

// Selects `source` or one of its music folders; a page that reads them opens again in them
// when the change reaches the events stream.
async function select(path, body, source = state.source) {
  await api(path, "POST", body);
  state.source = source;
  updateSources(await api("/sources"));
}

// Selects the library at `index` of the source menu, from 0; a digit row and Next library's key pick it.
async function selectSourceAt(index) {
  const item = sources[(index + sources.length) % Math.max(sources.length, 1)];
  if (item && item.id !== state.source) await select("/sources/select", { id: item.id }, item.id);
}

const selectNextSource = () => selectSourceAt(sources.findIndex((item) => item.id === state.source) + 1);

let editingSource = null;
// The first run's pending add, settled by the source form's response.
let firstSource = null;
let integrationSaved = null;
// What follows the removal of the connection being edited.
let integrationRemoved = null;

// The first run: the source list with what the Rufin machine found, then, while the first
// library loads, pages of what to set up over the library's progress. It follows GTK's
// first-run dialog.
const sourceKinds = [
  ["local", "Local"], ["jellyfin", "Jellyfin"], ["emby", "Emby"], ["navidrome", "Navidrome"],
  ["open_subsonic", "OpenSubsonic"], ["web_dav", "WebDAV"], ["smb", "SMB / Samba"],
];
const kindIcon = (kind) => sourceIcon({ web_dav: "webdav", open_subsonic: "subsonic" }[kind] || kind);

function welcomeRow(title, subtitle, image, action) {
  const row = el("button", "pref-row welcome-row");
  row.type = "button";
  const label = el("span", "pref-label");
  label.append(el("span", "", title), el("small", "", subtitle));
  row.append(image, label, action);
  return row;
}

async function findSources() {
  const status = $("welcome-found-status");
  status.textContent = tr("Searching Local Network");
  const found = await api("/sources/found");
  const rows = [];
  if (found.music_folder) {
    const add = el("span", "welcome-add primary", tr("Add"));
    const row = welcomeRow(tr("Music folder"), found.music_folder, icon("rufin-folder-music-symbolic"), add);
    row.addEventListener("click", () => addFirstSource(() => api("/sources/local", "POST", { paths: [found.music_folder] })));
    rows.push(row);
  }
  for (const server of found.servers) {
    const kind = sourceKinds.find(([kind]) => kind === server.kind);
    // Plex signs in on the Rufin machine; the web has no form for it.
    if (!kind) continue;
    const row = welcomeRow(server.name, `${kind[1]}, ${server.address}`, kindIcon(server.kind), icon("rufin-go-next-symbolic"));
    row.addEventListener("click", () => run(() => openSource(null, null, server)));
    rows.push(row);
  }
  const again = button(tr("Search Again"), () => run(findSources), "rufin-view-refresh-symbolic", "pref-row welcome-row welcome-search");
  again.append(document.createTextNode(tr("Search Again")));
  $("welcome-found").replaceChildren(...rows, again);
  status.textContent = found.servers.length ? "" : tr("No Servers Found");
}

function openWelcome() {
  $("welcome-choices").hidden = false;
  $("welcome-setup").hidden = true;
  const tile = (image, title, first) => {
    const tile = el("button", "welcome-kind");
    tile.type = "button";
    tile.append(image, el("span", "", title));
    tile.addEventListener("click", () => run(() => openSource(null, null, first)));
    return tile;
  };
  $("welcome-kinds").replaceChildren(...sourceKinds.map(([kind, title]) => tile(kindIcon(kind), tr(title), { kind })));
  // The drives and music services plugins add follow Rufin's own kinds.
  run(async () => $("welcome-kinds").append(...(await api("/sources/plugins")).map((drive) =>
    tile(icon("rufin-insert-object-symbolic"), drive.title, { kind: `plugin:${drive.plugin}`, name: drive.title }))));
  if (!$("welcome-dialog").open) $("welcome-dialog").showModal();
  run(findSources);
}

// Whether the first source is still being added, and the progress of the library that loads.
let addingFirst = false;
let libraryProgress = null;
let libraryText = "";
function showFirstLibrary() {
  const loading = addingFirst || !!libraryProgress;
  $("welcome-library").classList.toggle("ready", !loading);
  $("welcome-progress").textContent = libraryProgress ? libraryText
    : loading ? tr("Preparing library...") : tr("Your library is ready");
  const bar = $("welcome-bar");
  bar.hidden = !loading;
  if (libraryProgress?.total > 0 && !["connecting", "finalizing"].includes(libraryProgress.stage))
    bar.value = Math.min(1, libraryProgress.completed / libraryProgress.total);
  else bar.removeAttribute("value");
}

// One setup page at a time; the last one's Next starts listening.
let setupPage = 0;
function showSetupPage(page) {
  const pages = [...$("welcome-pages").children];
  setupPage = page;
  pages.forEach((shown, index) => (shown.hidden = index !== page));
  [...$("welcome-dots").children].forEach((dot, index) => dot.setAttribute("aria-current", String(index === page)));
  $("welcome-back").hidden = page === 0;
  $("welcome-next").textContent = page === pages.length - 1 ? tr("Start Listening") : tr("Next");
  $("welcome-pages").scrollTop = 0;
}

// Shows the setup pages while `add` runs: they are the only thing to read meanwhile.
async function addFirstSource(add) {
  $("welcome-choices").hidden = true;
  $("welcome-setup").hidden = false;
  showSetupPage(0);
  addingFirst = true;
  showFirstLibrary();
  if (!$("welcome-dialog").open) $("welcome-dialog").showModal();
  run(showSettings);
  loadIntegrations();
  try {
    const result = await add();
    state.source = result.id;
    updateSources(await api("/sources"));
    document.dispatchEvent(new Event("rufin-sources"));
    navigate("Home");
  } catch (error) {
    openWelcome();
    throw error;
  } finally {
    addingFirst = false;
    showFirstLibrary();
  }
}

async function openSource(item = null, integration = null, first = null) {
  integrationSaved = integration?.saved || null;
  integrationRemoved = integration?.removed || null;
  if (item && integration) {
    const preset = await api(`/integrations/files/edit?${new URLSearchParams({ id: item.id })}`);
    editingSource = { id: item.id, kind: item.kind, preset };
  } else {
    editingSource = item ? await api(`/sources/edit?${new URLSearchParams({ id: item.id })}`) : null;
  }
  $("source-form").reset();
  $("source-error").textContent = "";
  $("source-title").textContent = integration ? tr("File connection") : item ? tr("Edit Source") : tr("Add Source");
  $("source-submit").textContent = item ? tr("Save") : integration ? tr("Connect") : tr("Add Source");
  $("source-label").placeholder = integration ? tr("Connection name") : tr("My music");
  for (const [kind, title] of [["plex", tr("Plex")], ["peer", tr("Rufin Connect")], ["plugin", tr("Plugin")]]) {
    $("source-kind").querySelector(`[value="${kind}"]`)?.remove();
    if (editingSource?.kind === kind) $("source-kind").append(new Option(title, kind));
  }
  // The drives and music services plugins add, after Rufin's own kinds; one takes only a
  // name. A connection made for the sync folder can be a drive too, of the plugin chosen.
  for (const option of $("source-kind").querySelectorAll('[value^="plugin:"]')) option.remove();
  if (!item && (!integration || integration.kind.startsWith("plugin:")))
    for (const drive of await api(integration ? "/sources/drives" : "/sources/plugins"))
      $("source-kind").append(Object.assign(new Option(drive.title, `plugin:${drive.plugin}`), { title: drive.subtitle }));
  $("source-kind").value = editingSource
    ? { webdav: "web_dav", subsonic: "open_subsonic" }[editingSource.kind] ||
      editingSource.kind
    : integration
      ? (integration.kind.startsWith("plugin:") ? integration.kind : integration.kind === "webdav" ? "web_dav" : "smb")
      : "local";
  // A connection that is not a music source is removed here; a music source is forgotten.
  $("source-remove").hidden = !(item && integration && !item.music_source);
  $("source-kind").disabled = !!editingSource || !!integration;
  $("source-kind").hidden = !!integration;
  document.querySelector('label[for="source-kind"]').hidden = !!integration;
  if (first) {
    $("source-kind").value = first.kind;
    $("source-label").value = first.name || "";
    $("server-url").value = first.address || "";
  }
  sourceFields();
  const fileSource = !integration && editingSource && ["local", "smb", "webdav"].includes(editingSource.kind);
  $("source-playlist-save-row").hidden = !fileSource;
  if (fileSource) $("source-playlist-save").checked = (await api(`/playlists/source-settings?source=${encodeURIComponent(item.id)}`)).auto_save;
  if (editingSource?.kind === "local")
    $("source-paths").value = editingSource.roots.join("\n");
  deviceFolders(item);
  const mapped = !!item && !integration && localAccessKinds.includes($("source-kind").value);
  $("source-local-access").hidden = !mapped;
  $("source-local-access").replaceChildren();
  if (mapped) run(() => localAccessEditor($("source-local-access"), item.id));
  $("excluded-folders").value = (editingSource?.excluded_titles || editingSource?.excluded_folders || editingSource?.preset?.file_settings?.excluded_folders || []).join("\n");
  if (editingSource?.preset) {
    const preset = editingSource.preset;
    $("source-label").value = preset.credentials.source_name;
    $("server-url").value =
      preset.plex_settings?.address_override || preset.credentials.server_url;
    $("local-url").value = preset.credentials.local_server_url || "";
    $("username").value = preset.credentials.username;
    $("trust-certificate").checked = preset.credentials.trust_invalid_cert;
    $("authentication").value =
      preset.file_settings?.authentication ||
      preset.credentials.open_subsonic_authentication ||
      "password";
  }
  $("source-dialog").showModal();
}

// The server kinds whose files Local File Access finds on the Rufin machine.
const localAccessKinds = ["jellyfin", "emby", "plex", "navidrome", "open_subsonic"];

// A server source's Local File Access, as GTK's manage-server page edits it: folder pairs,
// each saying the server's files under its server folder are under its local folder on the
// Rufin machine. The list is a draft until Reload saves it, apart from the dialog's Save.
// `sample` is the track that asked for local access, which a pair must find; `saved` follows
// a save.
function localAccessEditor(host, id, sample = null, saved = null) {
  const same = (a, b) => JSON.stringify(a.map(pairKey)) === JSON.stringify(b.map(pairKey));
  const pairKey = (pair) => [pair.server_folder, pair.local_folder, pair.subfolder || ""];
  let savedPairs = [];
  let draft = [];
  let status = null;
  let failure = "";
  let saving = false;
  let guessing = false;
  let waiting = false;
  let asked = 0;
  let timer = null;
  // Each pair's row: {node, title, subtitle, folder, server, sample, local}.
  let rows = [];

  const heading = el("h4", "", tr("Local File Access"));
  const note = el("p", "pref-note", tr("Use local files for playback, lyrics, and supported metadata editing"));
  const group = el("div", "pref-group local-access");
  const sampleRow = el("div", "pref-row");
  if (sample) {
    const label = el("span", "pref-label");
    label.append(el("span", "", tr("Server Sample")), el("small", "local-access-path", sample));
    sampleRow.append(label);
  }
  const list = el("div", "local-access-pairs");
  const add = el("button", "pref-row pref-action");
  add.type = "button";
  add.append(icon("rufin-list-add-symbolic"), document.createTextNode(tr("Add Folder")));
  add.addEventListener("click", () => chooseFolder(draft.at(-1)?.local_folder, (path) => run(() => addFolder(path))));
  group.append(...(sample ? [sampleRow] : []), list, add);
  const line = el("p", "pref-note local-access-status");
  line.setAttribute("role", "status");
  const reload = el("button", "local-access-reload");
  reload.type = "button";
  reload.append(icon("rufin-view-refresh-symbolic"), document.createTextNode(tr("Reload")));
  reload.addEventListener("click", () => run(save));
  const footer = el("div", "local-access-footer");
  footer.append(line, reload);
  host.replaceChildren(heading, note, group, footer);

  // A pair's line under its folder: where its files are on the server and how many it holds.
  function subtitle(pair, held) {
    if (held && !held.reachable) return tr("Folder not found");
    const folder = pair.server_folder || tr("Paths as the server reports them");
    return held ? `${folder}, ${held.track_text}` : folder;
  }

  function show() {
    rows.forEach((row, index) => {
      const pair = draft[index];
      const held = status?.pairs?.length === draft.length ? status.pairs[index] : null;
      row.title.textContent = pair.local_folder;
      row.subtitle.textContent = subtitle(pair, held);
      row.folder.textContent = pair.local_folder;
      row.sample.textContent = held?.sample_source_path || tr("No server path is under this folder");
      row.local.textContent = held?.sample_source_path ? held.sample_local_path || "" : tr("No server path is under this folder");
    });
    const changed = !same(draft, savedPairs);
    line.classList.toggle("error", !!failure);
    line.textContent = failure
      || (changed ? tr("Reload to apply changes") : savedPairs.length && status ? status.saved_text : "");
    line.hidden = !line.textContent;
    reload.hidden = !(changed || saving || failure);
    reload.disabled = saving || guessing || waiting;
  }

  // One row a pair, opened under its folder as GTK's expander row.
  function render(open = -1) {
    const opened = rows.map((row) => row.node.open);
    rows = draft.map((pair, index) => {
      const node = el("details", "local-access-pair");
      node.open = index === open || !!opened[index];
      const summary = el("summary", "pref-row");
      const label = el("span", "pref-label");
      const title = el("span", "local-access-path");
      const sub = el("small");
      label.append(title, sub);
      const remove = button(tr("Remove Folder"), () => {
        draft.splice(index, 1);
        render();
        changed();
      }, "rufin-user-trash-symbolic");
      // Removing does not open or close the row.
      remove.addEventListener("click", (event) => event.preventDefault());
      summary.append(label, remove, icon("rufin-pan-down-symbolic"));
      const field = (name, control) => {
        const row = el("div", "pref-row");
        const label = el("span", "pref-label");
        const value = el("small", "local-access-path");
        label.append(el("span", "", name), value);
        row.append(label, ...(control ? [control] : []));
        node.append(row);
        return value;
      };
      const choose = button(tr("Choose"), () => chooseFolder(pair.local_folder, (path) => {
        pair.local_folder = path;
        pair.subfolder = "";
        changed();
      }), null, "");
      const folder = field(tr("Local Folder"), choose);
      const entry = el("div", "pref-row");
      const server = el("input");
      server.setAttribute("aria-label", tr("Server Folder"));
      server.value = pair.server_folder;
      server.placeholder = tr("Paths as the server reports them");
      entry.append(el("span", "pref-label", tr("Server Folder")), server);
      node.append(entry);
      const typed = () => {
        pair.server_folder = server.value;
        changed(300);
      };
      server.addEventListener("input", typed);
      // Enter keeps the folder; it does not save the dialog.
      server.addEventListener("keydown", (event) => {
        if (event.key === "Enter") event.preventDefault();
      });
      bindSuggestions(server, async (text) => (status?.server_folders || [])
        .filter((choice) => choice.path.toLowerCase().includes(text.trim().toLowerCase()))
        .map((choice) => ({ value: choice.path, name: choice.path || tr("Paths as the server reports them"), tracks: choice.track_text })),
      (choice) => {
        server.value = choice.value;
        pair.server_folder = choice.value;
        changed();
      });
      const sample = field(tr("Server Sample"));
      const local = field(tr("Mapped Local Path"));
      node.prepend(summary);
      return { node, title, subtitle: sub, folder, sample, local };
    });
    list.replaceChildren(...rows.map((row) => row.node));
    show();
  }

  // Asks what the draft holds, after `delay` while typing; an answer to an older draft is
  // dropped.
  function changed(delay = 0) {
    failure = "";
    waiting = true;
    const ask = ++asked;
    show();
    clearTimeout(timer);
    timer = setTimeout(() => run(async () => {
      try {
        const answer = await api("/sources/local-access/status", "POST", { id, pairs: draft });
        if (ask === asked) status = answer;
      } finally {
        if (ask === asked) {
          waiting = false;
          show();
        }
      }
    }), delay);
  }

  async function addFolder(path) {
    guessing = true;
    show();
    try {
      const guess = await api("/sources/local-access/guess", "POST", { id, local_folder: path, pairs: draft, sample_source_path: sample });
      draft.push({ server_folder: guess.server_folder ?? "", local_folder: path, subfolder: "" });
    } finally {
      guessing = false;
    }
    render(draft.length - 1);
    changed();
  }

  async function load() {
    const ask = ++asked;
    const access = await api(`/sources/local-access?${new URLSearchParams({ id })}`);
    if (ask !== asked) return;
    clearTimeout(timer);
    waiting = false;
    savedPairs = access.pairs;
    draft = structuredClone(access.pairs);
    status = access.status;
    render();
  }

  async function save() {
    saving = true;
    failure = "";
    show();
    try {
      await api("/sources/local-access", "PUT", { id, pairs: draft, sample_source_path: sample });
      await load();
      saved?.();
    } catch (error) {
      failure = error.message;
    } finally {
      saving = false;
      show();
    }
  }

  render();
  return load();
}

// The metadata editor's recovery when a track's file is not found on the Rufin machine: the
// source's Local File Access with that track as the sample; `retry` opens the edit again once
// a Reload saves the folders.
function openLocalAccessRecovery(required, retry) {
  const dialog = $("local-access-dialog");
  const saved = () => {
    dialog.close();
    run(retry);
  };
  dialog.showModal();
  return localAccessEditor($("local-access-content"), required.source_id, required.source_path, saved);
}

// A connection's kind as the sync folder's storage names it: a drive's is `plugin:<its plugin>`.
export const connectionKind = (item) => (item.kind === "plugin" ? `plugin:${item.plugin}` : item.kind);

export async function chooseFileIntegration(kind, saved) {
  const connections = (await api("/integrations/files")).filter((item) => connectionKind(item) === kind);
  if (!connections.length) return openSource(null, {kind, saved});
  const dialog = $("integration-reuse-dialog");
  const choices = $("integration-reuse");
  choices.replaceChildren(...connections.map((item) => new Option(item.name, item.id)));
  dialog.returnValue = "cancel";
  dialog.addEventListener("close", () => {
    if (dialog.returnValue === "use") run(() => saved(choices.value));
    if (dialog.returnValue === "new") run(() => openSource(null, {kind, saved}));
  }, {once: true});
  dialog.showModal();
}

// The folders chosen on the device itself: each with where it is, and Remove. Adding one
// takes the device's own folder picker.
function deviceFolders(item) {
  const list = $("source-device-folders");
  const folders = editingSource?.device_folders || [];
  list.hidden = !folders.length;
  list.replaceChildren(...folders.map((folder) => {
    const row = document.createElement("li");
    const remove = document.createElement("button");
    remove.type = "button";
    remove.textContent = tr("Remove");
    remove.addEventListener("click", async () => {
      await api("/sources/local/folders", "DELETE", { path: folder.path });
      editingSource = await api(`/sources/edit?${new URLSearchParams({ id: item.id })}`);
      deviceFolders(item);
      sourceFields();
    });
    row.append(`${folder.name} (${folder.unavailable ? tr("Unavailable") : folder.location}) `, remove);
    return row;
  }));
}

// An excluded folder the form shows by its title is saved as the folder it stands for.
function excludedFolders() {
  const titles = [...(editingSource?.excluded_titles || [])];
  const values = [...(editingSource?.excluded_folders || [])];
  return $("excluded-folders").value.split("\n").filter((path) => path.length).map((path) => {
    const known = titles.indexOf(path);
    if (known < 0) return path;
    titles.splice(known, 1);
    return values.splice(known, 1)[0];
  });
}

function sourceFields() {
  const kind = $("source-kind").value;
  const local = kind === "local";
  // A Connect source and a plugin's drive take only a name.
  const peer = kind === "peer" || kind === "plugin" || kind.startsWith("plugin:");
  $("local-fields").hidden = !local;
  $("remote-fields").hidden = local || peer;
  $("source-paths").required = local && !editingSource?.device_folders?.length;
  $("server-url").required = !local && !peer && kind !== "plex";
  for (const id of ["username", "password"]) {
    $(id).hidden = kind === "plex";
    document.querySelector(`label[for="${id}"]`).hidden = kind === "plex";
  }
  const server = ["jellyfin", "emby", "navidrome", "open_subsonic"].includes(kind);
  $("username").required = server;
  $("password").required = false;
  $("local-url").hidden = !server;
  document.querySelector('label[for="local-url"]').hidden = !server;
  const files = kind === "web_dav" || kind === "smb";
  $("source-exclusions").hidden = !!integrationSaved || !(files || (local && editingSource));
  // Folders on the Rufin machine: a server's exclusions are its own paths.
  $("browse-exclusions").hidden = !local;
  const choices = files
    ? [
        ["password", tr("Password")],
        ["anonymous", tr("Anonymous")],
        ["bearer", tr("Bearer token")],
      ]
    : [
        ["password", tr("Password")],
        ["legacy_password", tr("Legacy password")],
        ["api_key", tr("API key")],
      ];
  $("authentication").replaceChildren(
    ...choices.map(([value, label]) => new Option(label, value)),
  );
  const hidden = ["jellyfin", "emby", "local", "plex"].includes(kind);
  $("authentication").hidden = hidden;
  document.querySelector('label[for="authentication"]').hidden = hidden;
}

// A local source's folders, picked on the Rufin machine as the system's folder dialog does in the
// app: the folders it holds, from where its music folder is or the last path given.
let browsing = null;

async function showFolder(path) {
  const asked = new URLSearchParams({ ...(path ? { path } : {}), ...(browsing.files ? { files: "true" } : {}) });
  const listing = await api(`/sources/local/browse${asked.size ? `?${asked}` : ""}`);
  browsing.path = listing.path;
  browsing.parent = listing.parent;
  $("folder-path").textContent = listing.path;
  $("folder-up").disabled = !listing.parent;
  $("folder-choose").disabled = !listing.readable;
  const rows = listing.folders.map((folder) => {
    const row = el("button", "pref-row folder-row");
    row.type = "button";
    row.disabled = !folder.readable;
    const label = el("span", "pref-label");
    label.append(el("span", "", folder.name));
    if (!folder.readable) label.append(el("small", "", tr("Rufin can't read this folder")));
    row.append(icon("rufin-folder-symbolic"), label);
    row.addEventListener("click", () => run(() => showFolder(folder.path)));
    return row;
  });
  // A file to pick: a click on one picks it.
  for (const file of listing.files || []) {
    const row = el("button", "pref-row folder-row");
    row.type = "button";
    const label = el("span", "pref-label");
    label.append(el("span", "", file.name));
    row.append(icon("rufin-document-open-symbolic"), label);
    row.addEventListener("click", () => {
      browsing.path = file.path;
      $("folder-dialog").close("choose");
    });
    rows.push(row);
  }
  if (!listing.readable) rows.push(el("p", "folder-empty", tr("Rufin can't read this folder")));
  else if (!rows.length) rows.push(el("p", "folder-empty", tr("No folders here")));
  $("folder-list").replaceChildren(...rows);
}

// Picks one folder on the Rufin machine, starting at `start` when that is an absolute path,
// and hands its path to `then`.
function chooseFolder(start, then) {
  browsing = { target: null, path: null, parent: null, then };
  $("folder-dialog-title").textContent = tr("Choose a Folder");
  $("folder-choose").hidden = false;
  $("folder-choose").textContent = tr("Choose");
  $("folder-list").replaceChildren();
  $("folder-dialog").showModal();
  run(() => showFolder(/^(\/|[A-Za-z]:[\\/])/.test(start || "") ? start : null));
}

// Picks one file on the Rufin machine, starting in the folder of `start` when that is an
// absolute path, and hands its path to `then`.
function chooseFile(start, then) {
  browsing = { target: null, path: null, parent: null, then, files: true };
  $("folder-dialog-title").textContent = tr("Choose a File");
  $("folder-choose").hidden = true;
  $("folder-list").replaceChildren();
  $("folder-dialog").showModal();
  const folder = /^(\/|[A-Za-z]:[\\/])/.test(start || "") ? start.replace(/[\\/][^\\/]*$/, "") || "/" : null;
  run(() => showFolder(folder));
}

function browseFolders(target) {
  const lines = target.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const last = lines.at(-1);
  browsing = { target, path: null, parent: null };
  $("folder-dialog-title").textContent = tr("Choose a Folder");
  $("folder-choose").hidden = false;
  $("folder-choose").textContent = tr("Add This Folder");
  $("folder-list").replaceChildren();
  $("folder-dialog").showModal();
  // An absolute path given last opens there; a relative one is the music folder's.
  run(() => showFolder(/^(\/|[A-Za-z]:[\\/])/.test(last || "") ? last : null));
}

function initFolders() {
  for (const trigger of document.querySelectorAll(".browse-folders"))
    trigger.addEventListener("click", () => browseFolders($(trigger.dataset.target)));
  $("folder-up").addEventListener("click", () => {
    if (browsing?.parent) run(() => showFolder(browsing.parent));
  });
  $("folder-dialog").addEventListener("close", () => {
    if ($("folder-dialog").returnValue !== "choose" || !browsing?.path) return;
    if (browsing.then) return browsing.then(browsing.path);
    const { target, path } = browsing;
    const lines = target.value.split("\n").map((line) => line.trim()).filter(Boolean);
    if (!lines.includes(path)) target.value = [...lines, path].join("\n");
    target.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function init() {
  initFolders();
  $("source-menu-button").removeAttribute("popovertarget");
  $("source-menu-button").addEventListener("click", () =>
    run(async () => {
      updateSources(await api("/sources"));
      const menu = $("source-menu");
      menu.replaceChildren(el("div", "menu-heading", tr("Select Source")));
      for (const item of sources) {
        const choose = button(
          item.name,
          async () => {
            menu.hidePopover();
            await select("/sources/select", { id: item.id }, item.id);
          },
          null,
          "menu-item",
        );
        choose.replaceChildren(
          sourceIcon(item.kind),
          document.createTextNode(item.name),
        );
        if (item.id === state.source) choose.append(icon("rufin-object-select-symbolic"));
        choose.setAttribute("role", "menuitemradio");
        choose.setAttribute("aria-checked", String(item.id === state.source));
        menu.append(choose);
      }
      const manage = button(
        tr("Manage"),
        () => {
          menu.hidePopover();
          openPreferences("library");
        },
        "rufin-document-edit-symbolic",
        "menu-item",
      );
      manage.append(document.createTextNode(tr("Manage")));
      const add = button(
        tr("Add a new source"),
        () => {
          menu.hidePopover();
          openSource();
        },
        "rufin-list-add-symbolic",
        "menu-item",
      );
      add.append(document.createTextNode(tr("Add a new source")));
      menu.append(manage, add);
      if (libraries.length) {
        menu.append(el("div", "menu-heading", tr("Server Library")));
        for (const library of [
          { id: null, name: tr("All Music") },
          ...libraries,
        ]) {
          const choose = button(
            library.name,
            async () => {
              menu.hidePopover();
              await select("/sources/library", {
                source: state.source,
                library: library.id,
              });
            },
            null,
            "menu-item",
          );
          if (library.id === state.selectedLibrary)
            choose.append(icon("rufin-object-select-symbolic"));
          choose.setAttribute("role", "menuitemradio");
          choose.setAttribute(
            "aria-checked",
            String(library.id === state.selectedLibrary),
          );
          menu.append(choose);
        }
      }
      menu.append(document.createElement("hr"));
      const offlineItem = button(
        offline.label,
        () => {
          menu.hidePopover();
          run(toggleOffline);
        },
        "rufin-airplane-mode-symbolic",
        "menu-item",
      );
      offlineItem.append(document.createTextNode(offline.label));
      if (offline.on) offlineItem.append(icon("rufin-object-select-symbolic"));
      offlineItem.setAttribute("role", "menuitemcheckbox");
      offlineItem.setAttribute("aria-checked", String(offline.on));
      menu.append(offlineItem);
      openPopup(menu, $("source-menu-button"), "end");
    }),
  );
  $("source-kind").addEventListener("change", sourceFields);
  $("source-remove").addEventListener("click", () => run(async () => {
    const name = editingSource.preset.credentials.source_name;
    if (!confirm(tr("Rufin forgets {name} here and on your paired devices. Files on it stay where they are, and a sync folder on it turns off.", { name }))) return;
    await api("/integrations/files", "DELETE", { id: editingSource.id });
    $("source-dialog").close();
    integrationRemoved?.();
  }));
  // An API key stands in for the username.
  $("authentication").addEventListener("change", () => {
    const server = ["jellyfin", "emby", "navidrome", "open_subsonic"].includes($("source-kind").value);
    $("username").required = server && $("authentication").value !== "api_key";
    $("password").required = server && $("authentication").value === "api_key";
  });
  sourceFields();
  htmx.defineExtension("source-form", {
    onEvent(name, event) {
      if (name === "htmx:configRequest") {
        event.detail.headers["Content-Type"] = "application/json";
        event.detail.verb = editingSource ? "patch" : "post";
        event.detail.path = integrationSaved ? "/api/integrations/files" : "/api/sources";
      }
    },
    encodeParameters() {
      return JSON.stringify(sourceInput());
    },
  });
  $("source-form").addEventListener("htmx:beforeRequest", () => {
    $("source-error").textContent = "";
    // The first source loads behind the first run's last page.
    if (!sources.length && !editingSource && !integrationSaved) {
      $("source-dialog").close();
      run(() => addFirstSource(() => new Promise((resolve, reject) => { firstSource = { resolve, reject }; })));
    }
  });
  document.addEventListener("click", (event) => {
    if (event.target.closest("[data-open-source]")) openWelcome();
  });
  $("welcome-back").addEventListener("click", () => showSetupPage(setupPage - 1));
  $("welcome-next").addEventListener("click", () => {
    if (setupPage === $("welcome-pages").children.length - 1) $("welcome-dialog").close();
    else showSetupPage(setupPage + 1);
  });
  for (const row of $("welcome-scrobbling").children)
    row.addEventListener("click", () => openIntegrationPage(row.dataset.integration));
  // The first run's setup ends when its dialog closes, however it does.
  $("welcome-dialog").addEventListener("close", () => run(() => api("/sources/finish-setup", "POST")));
  $("source-form").addEventListener("htmx:afterRequest", (event) =>
    run(async () => {
      const xhr = event.detail.xhr;
      if (!xhr.status) return;
      const result = JSON.parse(xhr.responseText);
      const first = firstSource;
      firstSource = null;
      if (!event.detail.successful) {
        if (first) {
          first.reject(new Error(result.error));
          $("source-dialog").showModal();
        }
        $("source-error").textContent = result.error;
        return;
      }
      if (first) {
        $("password").value = "";
        first.resolve(result);
        return;
      }
      if (integrationSaved) {
        const saved = integrationSaved;
        const id = editingSource?.id || result.id;
        $("source-dialog").close();
        $("password").value = "";
        await saved(id);
        return;
      }
      if (!editingSource) state.source = result.id;
      if (editingSource && !$("source-playlist-save-row").hidden) await api("/playlists/source-settings", "PATCH", { source: editingSource.id, auto_save: $("source-playlist-save").checked });
      $("source-dialog").close();
      $("password").value = "";
      updateSources(await api("/sources"));
      document.dispatchEvent(new Event("rufin-sources"));
      if (!editingSource) navigate("Home");
    }),
  );
}

function sourceInput() {
  const kind = $("source-kind").value,
    name = $("source-label").value.trim(),
    url = $("server-url").value.trim(),
    username = $("username").value,
    secret = $("password").value,
    trust = $("trust-certificate").checked;
  let input;
  const excluded = excludedFolders();
  if (kind === "local")
    input = {
      type: "local",
      data: {
        ...(editingSource ? { excluded_folders: excluded } : {}),
        roots: $("source-paths")
          .value.split("\n")
          .map((path) => path.trim())
          .filter(Boolean),
      },
    };
  else if (kind.startsWith("plugin:"))
    input = {
      type: "plugin",
      data: { plugin: kind.slice("plugin:".length), name: name || $("source-kind").selectedOptions[0].text },
    };
  else if (["web_dav", "smb"].includes(kind))
    input = {
      type: kind,
      data: {
        name: name || (integrationSaved ? (kind === "smb" ? tr("SMB / Samba") : tr("WebDAV")) : "My music"),
        settings: {
          ...(editingSource?.preset?.file_settings || { alternate_urls: [], folders: [], domain: "", certificate_pem: null, require_smb_encryption: false }),
          url,
          excluded_folders: excluded,
          username,
          authentication: $("authentication").value,
          trust_invalid_certificate: trust,
        },
        credentials: { secret, headers: [] },
      },
    };
  else {
    const credentials = {
      source_name: name || null,
      server_url: url,
      local_server_url: $("local-url").value.trim() || null,
      username,
      secret,
      trust_invalid_cert: trust,
    };
    input = ["jellyfin", "emby"].includes(kind)
      ? {
          type: "jellyfin_emby",
          data: { kind, credentials },
        }
      : {
          type: "open_subsonic",
          data: {
            kind,
            credentials,
            authentication: $("authentication").value,
          },
        };
  }
  if (editingSource) {
    const preset = editingSource.preset;
    if (kind === "peer" || kind === "plugin") input = { type: "name", data: { name } };
    else if (kind === "plex")
      input = {
        type: "plex",
        data: {
          settings: {
            ...preset.plex_settings,
            name,
            address_override: url || null,
            trust_invalid_cert: trust,
          },
        },
      };
    else if (["web_dav", "smb"].includes(kind))
      input = {
        type: "files",
        data: {
          name,
          settings: {
            ...preset.file_settings,
            excluded_folders: excluded,
            url,
            username,
            authentication: $("authentication").value,
            trust_invalid_certificate: trust,
          },
          credentials: { secret: secret || null, headers: null },
        },
      };
    else if (kind === "jellyfin" || kind === "emby") {
      delete input.data.kind;
      input.data.connect_manually = !preset.emby_connect;
    } else if (
      kind === "local" &&
      $("source-paths").value === editingSource.roots.join("\n")
    )
      input.data.roots = editingSource.roots;
    input.data.source_id = editingSource.id;
  }
  return input;
}
export {
  chooseFile,
  chooseFolder,
  openLocalAccessRecovery,
  openSource,
  selectNextSource,
  selectSourceAt,
  openWelcome,
  ratings,
  showSourceProgress,
  sources,
  offlineEmpty,
  toggleOffline,
  sourceIcon,
  updateSources,
  init,
};
