import { loadIntegrations, openIntegrationPage } from "./integrations.js";
import { openPreferences, showRatingWrites, showSettings } from "./preferences.js";
import { tr } from "./ui.js";
import { api, state } from "./connection.js";

import { navigate, reopen } from "./library.js";

import { $, button, clearSticky, el, icon, notice, openPopup, run, setSticky } from "./ui.js";

let sources = [];
// The app-wide rating switches the sources follow, as core words them.
let ratings = null;

let libraries = [];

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
  markSource();
  showRatingWrites();
}

// Marks the source button while the server of the page's source does not answer.
function markSource() {
  const unreachable = sources.some((item) => item.id === state.source && item.unreachable);
  const button = $("source-menu-button");
  button.classList.toggle("source-unreachable", unreachable);
  button.title = unreachable ? tr("Server is unreachable") : tr("Select Source");
}

function sourceIcon(kind) {
  if (kind === "local") {
    const node = icon("rufin-symbolic");
    node.classList.add("source-icon");
    return node;
  }
  if (kind === "peer") {
    const node = icon("rufin-phonelink-symbolic");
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
      "musid",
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

// The first run: the source list with what the Rufin machine found, then, while the first
// library loads, pages of what to set up over the library's progress. It follows GTK's
// first-run dialog.
const sourceKinds = [
  ["local", "Local"], ["jellyfin", "Jellyfin"], ["emby", "Emby"], ["navidrome", "Navidrome"],
  ["open_subsonic", "OpenSubsonic"], ["web_dav", "WebDAV"], ["smb", "SMB / Samba"], ["musid", "musid"],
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
  $("welcome-kinds").replaceChildren(...sourceKinds.map(([kind, title]) => {
    const tile = el("button", "welcome-kind");
    tile.type = "button";
    tile.append(kindIcon(kind), el("span", "", tr(title)));
    tile.addEventListener("click", () => run(() => openSource(null, null, { kind })));
    return tile;
  }));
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
  if (item && integration) {
    const preset = await api(`/integrations/files/edit?${new URLSearchParams({ id: item.id })}`);
    editingSource = { id: item.id, kind: item.kind, preset };
  } else {
    editingSource = item ? await api(`/sources/edit?${new URLSearchParams({ id: item.id })}`) : null;
  }
  $("source-form").reset();
  $("source-error").textContent = "";
  // A musid form draws the source it opens with; the one before it shows through otherwise.
  stopMusidQrPoll();
  $("musid-fields")?.replaceChildren();
  $("source-title").textContent = integration ? tr("File connection") : item ? tr("Edit Source") : tr("Add Source");
  $("source-submit").textContent = item ? tr("Save") : integration ? tr("Connect") : tr("Add Source");
  $("source-label").placeholder = integration ? tr("Connection name") : tr("My music");
  for (const [kind, title] of [["plex", tr("Plex")], ["peer", tr("Rufin Connect")]]) {
    $("source-kind").querySelector(`[value="${kind}"]`)?.remove();
    if (editingSource?.kind === kind) $("source-kind").append(new Option(title, kind));
  }
  $("source-kind").value = editingSource
    ? { webdav: "web_dav", subsonic: "open_subsonic" }[editingSource.kind] ||
      editingSource.kind
    : integration ? (integration.kind === "webdav" ? "web_dav" : "smb") : "local";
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
  $("excluded-folders").value = (editingSource?.excluded_titles || editingSource?.excluded_folders || editingSource?.preset?.file_settings?.excluded_folders || []).join("\n");
  if (editingSource?.preset) {
    const preset = editingSource.preset;
    $("source-label").value = preset.credentials.source_name || preset.source?.name || "";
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
  if ($("source-kind").value === "musid") {
    if (!editingSource && !$("source-label").value) $("source-label").value = tr("musid");
    await musidFields;
  }
  $("source-dialog").showModal();
}

export async function chooseFileIntegration(kind, saved) {
  const connections = (await api("/integrations/files")).filter((item) => item.kind === kind);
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

let musidQrTimer = null;
// Counts QR sessions, so the answer to a poll of a session that was stopped or replaced lands
// on nothing.
let musidQrRound = 0;
// Counts draws of the musid fields; a draw on its way ends once a newer one starts.
let musidDraw = 0;
// The musid fields' draw on its way, for the form that opened it to wait for.
let musidFields = null;
// The largest script file the import reads.
const LX_SCRIPT_MAX_BYTES = 10 * 1024 * 1024;

function stopMusidQrPoll() {
  musidQrRound += 1;
  if (musidQrTimer) {
    clearInterval(musidQrTimer);
    musidQrTimer = null;
  }
}

// The digest that tells same-named script files apart in their origin. SHA-256 comes with Web
// Crypto, which only a page served securely has; over plain HTTP two 32-bit passes stand in,
// marked so the two are never taken for one.
async function codeDigest(code) {
  const bytes = new TextEncoder().encode(code);
  if (globalThis.crypto?.subtle) {
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
    return [...digest].map((byte) => byte.toString(16).padStart(2, "0")).join("");
  }
  let high = 0x811c9dc5;
  let low = 0x9e3779b9;
  for (const byte of bytes) {
    high = Math.imul(high ^ byte, 0x01000193);
    low = Math.imul(low ^ byte, 0x85ebca6b);
  }
  const hex = (word) => (word >>> 0).toString(16).padStart(8, "0");
  return `fnv2-${hex(high)}${hex(low)}`;
}

async function renderMusidFields(disabledIds = []) {
  stopMusidQrPoll();
  const draw = ++musidDraw;
  const host = $("musid-fields");
  if (!host) return;
  const disabledSet = new Set(disabledIds);
  const { providers = [] } = await api("/sources/musid/providers");
  if (draw !== musidDraw) return;
  host.replaceChildren();
  const heading = el("h4", "", tr("Music Services"));
  host.append(heading);
  const qrBox = el("div", "musid-qr-box");
  qrBox.hidden = true;
  for (const entry of providers) {
    const { info, login } = entry;
    const row = el("div", "pref-row");
    const check = el("input");
    check.type = "checkbox";
    check.dataset.musidProvider = info.id;
    check.checked = !disabledSet.has(info.id);
    const label = el("label", "checkbox");
    let statusText = "";
    if (info.supports_qr_login || info.supports_cookie_login) {
      if (login === "LoggedOut") statusText = ` (${tr("Signed out")})`;
      else if (login === "Expired") statusText = ` (${tr("Session expired")})`;
      else if (login?.LoggedIn) {
        const who = login.LoggedIn.display_name || login.LoggedIn.user_id || "";
        statusText = who ? ` (${tr("Signed in")}: ${who})` : ` (${tr("Signed in")})`;
      }
    }
    label.append(check, document.createTextNode(`${tr(info.name)}${statusText}`));
    row.append(label);
    const startWebQr = (wechat) => () => run(async () => {
      stopMusidQrPoll();
      const round = musidQrRound;
      const session = await api("/sources/musid/qr/start", "POST", { provider_id: info.id, wechat });
      if (round !== musidQrRound) return;
      const img = el("img");
      img.src = session.png_data_url;
      img.alt = info.name;
      img.width = 180;
      img.height = 180;
      const msg = el("p", "", tr("Scan with the mobile app to sign in"));
      const again = button(tr("Refresh QR Code"), startWebQr(wechat), null, "text-button");
      qrBox.replaceChildren(img, msg, again);
      qrBox.hidden = false;
      musidQrTimer = setInterval(() => {
        if (!$("source-dialog").open) { stopMusidQrPoll(); return; }
        api("/sources/musid/qr/poll", "POST", { provider_id: info.id, key: session.key })
          .then((poll) => {
            if (round !== musidQrRound) return;
            if (poll.state === "Scanned")
              msg.textContent = poll.message || tr("Scanned — confirm on your phone");
            else if (poll.state === "Success") {
              stopMusidQrPoll();
              qrBox.hidden = true;
              notice(tr("Signed in"));
              run(() => renderMusidFields(selectedDisabledMusidProviders()));
            } else if (poll.state === "Expired") {
              stopMusidQrPoll();
              msg.textContent = tr("QR code expired — click Refresh");
            } else if (poll.state === "Failed") {
              stopMusidQrPoll();
              msg.textContent = poll.message || tr("QR login failed");
            } else {
              // Waiting: what the provider says of it, when it says anything (risk control, the
              // network, a busy server).
              msg.textContent = poll.message || tr("Scan with the mobile app to sign in");
            }
          })
          .catch((error) => {
            if (round !== musidQrRound) return;
            stopMusidQrPoll();
            msg.textContent = error.message;
          });
      }, 2000);
    });
    if (info.supports_qr_login)
      row.append(button(tr("QR Login"), startWebQr(false), null, "text-button"));
    if (info.supports_wechat_qr_login)
      row.append(button(tr("WeChat QR"), startWebQr(true), null, "text-button"));
    if (info.supports_cookie_login) {
      row.append(button(tr("Cookies"), () => {
        const raw = window.prompt(tr("Paste a browser Cookie header (key=value; ...)"), "");
        if (!raw) return;
        run(async () => {
          await api("/sources/musid/cookies", "POST", { provider_id: info.id, cookies: raw });
          notice(tr("Cookies saved"));
          await renderMusidFields(selectedDisabledMusidProviders());
        });
      }, null, "text-button"));
    }
    if (login && login !== "LoggedOut") {
      row.append(button(tr("Sign Out"), () => run(async () => {
        await api("/sources/musid/logout", "POST", { provider_id: info.id });
        await renderMusidFields(selectedDisabledMusidProviders());
      }), null, "text-button"));
    }
    host.append(row);
  }
  host.append(qrBox);

  const lxState = await api("/sources/musid/lx").catch(() => null);
  if (draw !== musidDraw) return;
  if (lxState) {
    const lxHeading = el("h4", "", tr("LX Music Custom Sources"));
    host.append(lxHeading);

    const preferRow = el("div", "pref-row");
    const preferCheck = el("input");
    preferCheck.type = "checkbox";
    preferCheck.checked = Boolean(lxState.prefer_lx);
    preferCheck.addEventListener("change", () => run(async () => {
      await api("/sources/musid/lx/prefer", "POST", { prefer_lx: preferCheck.checked });
    }));
    const preferLabel = el("label", "checkbox");
    preferLabel.append(preferCheck, document.createTextNode(tr("Prefer LX custom sources")));
    preferRow.append(preferLabel);
    host.append(preferRow);

    const importRow = el("div", "pref-row");
    const urlInput = el("input");
    urlInput.type = "text";
    urlInput.placeholder = tr("Script URL");
    const importBtn = button(tr("Import"), () => {
      const url = urlInput.value.trim();
      if (!url) return;
      run(async () => {
        await api("/sources/musid/lx/import", "POST", { url });
        notice(tr("Imported LX source"));
        await renderMusidFields(selectedDisabledMusidProviders());
      });
    }, null, "text-button");

    const fileInput = el("input");
    fileInput.type = "file";
    fileInput.accept = ".js,application/javascript,text/javascript";
    fileInput.hidden = true;
    fileInput.addEventListener("change", () => {
      const file = fileInput.files?.[0];
      if (!file) return;
      run(async () => {
        if (file.size > LX_SCRIPT_MAX_BYTES) {
          notice(tr("File is larger than 10 MiB: {name}", { name: file.name }));
          return;
        }
        // The Rufin machine keeps a script by its origin: a digest of what the file holds keeps
        // same-named files from different folders from replacing each other.
        const code = await file.text();
        await api("/sources/musid/lx/import", "POST", {
          origin: `upload:${file.name}:${await codeDigest(code)}`,
          code,
        });
        notice(tr("Imported LX source"));
        await renderMusidFields(selectedDisabledMusidProviders());
      });
    });
    const pickBtn = button(tr("Choose File..."), () => fileInput.click(), null, "text-button");
    importRow.append(urlInput, importBtn, pickBtn, fileInput);

    if (lxState.voicefox_importable > 0) {
      importRow.append(button(tr("Import from VoiceFox"), () => run(async () => {
        await api("/sources/musid/lx/import", "POST", { voicefox: true });
        notice(tr("Imported LX source"));
        await renderMusidFields(selectedDisabledMusidProviders());
      }), null, "text-button"));
    }
    host.append(importRow);

    for (const script of lxState.scripts || []) {
      const sRow = el("div", "pref-row");
      const sCheck = el("input");
      sCheck.type = "checkbox";
      sCheck.checked = Boolean(script.enabled);
      sCheck.addEventListener("change", () => run(async () => {
        await api("/sources/musid/lx/toggle", "POST", { id: script.id, enabled: sCheck.checked });
      }));
      const sLabel = el("label", "checkbox");
      const ver = script.version ? ` · ${script.version}` : "";
      const detail = script.last_error
        ? ` (${tr("Initialization failed")}: ${script.last_error})`
        : script.platforms?.length
          ? ` (${script.platforms.join("/")} · ${(script.qualities || []).join("/")})`
          : "";
      sLabel.append(sCheck, document.createTextNode(`${script.name}${ver}${detail}`));
      sRow.append(sLabel);

      const reloadBtn = button(tr("Reload Script"), () => run(async () => {
        await api("/sources/musid/lx/reload", "POST", { id: script.id });
        await renderMusidFields(selectedDisabledMusidProviders());
      }), null, "text-button");
      const delBtn = button(tr("Remove"), () => run(async () => {
        await api("/sources/musid/lx", "DELETE", { id: script.id });
        await renderMusidFields(selectedDisabledMusidProviders());
      }), null, "text-button");
      sRow.append(reloadBtn, delBtn);
      host.append(sRow);
    }
  }
}

function selectedDisabledMusidProviders() {
  return [...document.querySelectorAll("#musid-fields input[data-musid-provider]")]
    .filter((input) => !input.checked)
    .map((input) => input.dataset.musidProvider);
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
  const peer = kind === "peer";
  const musid = kind === "musid";
  $("local-fields").hidden = !local;
  if ($("musid-fields")) $("musid-fields").hidden = !musid;
  if (musid && $("musid-fields")) {
    // Draw the fields again from this form's own services; a new source keeps what was
    // unticked so far, and nothing shows through from the form opened before it.
    const disabled = editingSource
      ? editingSource.preset?.musid_settings?.disabled_providers || []
      : selectedDisabledMusidProviders();
    stopMusidQrPoll();
    $("musid-fields").replaceChildren();
    musidFields = renderMusidFields(disabled);
    run(() => musidFields);
  } else if (!musid) {
    stopMusidQrPoll();
  }
  $("remote-fields").hidden = local || peer || musid;
  $("source-paths").required = local && !editingSource?.device_folders?.length;
  $("server-url").required = !local && !peer && !musid && kind !== "plex";
  for (const id of ["username", "password"]) {
    $(id).hidden = kind === "plex" || musid;
    document.querySelector(`label[for="${id}"]`).hidden = kind === "plex" || musid;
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
  const hidden = ["jellyfin", "emby", "local", "plex", "musid"].includes(kind);
  $("authentication").hidden = hidden;
  document.querySelector('label[for="authentication"]').hidden = hidden;
}

// A local source's folders, picked on the Rufin machine as the system's folder dialog does in the
// app: the folders it holds, from where its music folder is or the last path given.
let browsing = null;

async function showFolder(path) {
  const listing = await api(`/sources/local/browse${path ? `?${new URLSearchParams({ path })}` : ""}`);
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
  if (!listing.readable) rows.push(el("p", "folder-empty", tr("Rufin can't read this folder")));
  else if (!rows.length) rows.push(el("p", "folder-empty", tr("No folders here")));
  $("folder-list").replaceChildren(...rows);
}

function browseFolders(target) {
  const lines = target.value.split("\n").map((line) => line.trim()).filter(Boolean);
  const last = lines.at(-1);
  browsing = { target, path: null, parent: null };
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
      openPopup(menu, $("source-menu-button"), "end");
    }),
  );
  $("source-kind").addEventListener("change", sourceFields);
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
  else if (kind === "musid")
    input = {
      type: "musid",
      data: {
        name: name || null,
        settings: {
          disabled_providers: selectedDisabledMusidProviders(),
        },
      },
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
    if (kind === "peer") input = { type: "peer", data: { name } };
    else if (kind === "musid")
      input = {
        type: "musid",
        data: {
          name: name || preset?.source?.name || "musid",
          settings: {
            disabled_providers: selectedDisabledMusidProviders(),
          },
        },
      };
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
  openSource,
  selectNextSource,
  selectSourceAt,
  openWelcome,
  ratings,
  showSourceProgress,
  sources,
  sourceIcon,
  updateSources,
  init,
};
