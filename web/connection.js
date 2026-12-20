import { showFound } from "./command.js";
import { pluginsChanged } from "./plugins.js";
import { showQueue } from "./queue.js";
import { tr } from "./ui.js";
import {
  applyAppearance,
  initialAppearance,
  applyColors,
  covers,
  $,
  notice,
  run,
  showNotice,
} from "./ui.js";

import { disposeHome, loadView, navigate, opened, showChanged, showPage, viewRequest } from "./library.js";

import { closeMenus } from "./menus.js";

import { coverRequest, showDictionary, showLyrics, showPlayback } from "./player.js";
import { showWaveform } from "./lyrics-edit.js";

import { openWelcome, showSourceProgress, updateSources } from "./sources.js";
import { refreshPins, resetPins } from "./pins.js";
import { refreshContinuation, watch as watchConnect } from "./connect.js";
import { refreshSessions } from "./controller.js";
import { openPreferences } from "./preferences.js";
import { watch as watchRooms } from "./rooms.js";
import { watch as watchOutputs } from "./output.js";
import { watch as watchVisualizer } from "./visualizer.js";

let session = null;
let initialPage = true;
let leavingPage = false;
let csrf = document.querySelector('meta[name="rufin-csrf"]').content;
let token = csrf
  ? ""
  : new URLSearchParams(location.hash.slice(1)).get("token") || "";

async function login() {
  if (!token) return;
  const response = await fetch("/session", {
    method: "POST",
    headers: { Accept: "application/json" },
    body: new URLSearchParams({ token }),
  });
  const result = await response.json();
  if (!response.ok) throw new Error(result.error);
  csrf = result.csrf;
  token = "";
}

// The events stream names itself so the page reads it sends become the page it follows.
function browserHeaders() {
  return { "X-Rufin-CSRF": csrf, ...(state.stream ? { "X-Rufin-Events": String(state.stream) } : {}) };
}

async function api(path, method = "GET", data, signal = session?.signal) {
  const response = await fetch(`/api${path}`, {
    method,
    signal,
    headers: {
      ...browserHeaders(),
      ...(data === undefined ? {} : { "Content-Type": "application/json" }),
    },
    body: data === undefined ? undefined : JSON.stringify(data),
  });
  if (response.status === 401) {
    disconnect();
    throw new Error(
      tr("The API token was not accepted. Please connect again."),
    );
  }
  if (response.status === 204) return;
  const result = await response.json();
  if (!response.ok)
    throw Object.assign(new Error(
      result.error ||
        tr("Request failed ({status})", { status: response.status }),
    ), { conflict: result.conflict === true, confirmation: result.confirmation, localAccess: result.local_access });
  return result;
}

async function fragment(path, target, signal = session?.signal, select) {
  signal?.throwIfAborted();
  const abort = () => htmx.trigger(target, "htmx:abort");
  let error;
  const completed = (event) => {
    if (event.detail.elt !== target) return;
    const xhr = event.detail.xhr;
    if (xhr.status === 401) disconnect();
    if (xhr.status >= 400) {
      let message = tr("Request failed ({status})", { status: xhr.status });
      try {
        message = JSON.parse(xhr.responseText).error || message;
      } catch {}
      error = new Error(message);
    }
  };
  target.addEventListener("htmx:afterRequest", completed);
  signal?.addEventListener("abort", abort, { once: true });
  try {
    await htmx.ajax("GET", path, {
      source: target,
      target,
      select,
      swap: "innerHTML",
    });
    signal?.throwIfAborted();
    if (error) throw error;
  } catch (error) {
    signal?.throwIfAborted();
    throw error || new Error(tr("Could not load this page"));
  } finally {
    target.removeEventListener("htmx:afterRequest", completed);
    signal?.removeEventListener("abort", abort);
  }
}

// Quick Connect: the code a browser that is not signed in shows, until a signed-in device
// approves it and the poll returns this browser's session. The poll and the clock end themselves
// once the dialog is closed, so a dialog closed and opened again at once keeps them.
let quickConnectPolling = false;
let quickConnectClock = null;
let quickConnectEnds = 0;

function showQuickConnectTime() {
  if (!$("login-dialog").open) {
    clearInterval(quickConnectClock);
    quickConnectClock = null;
    return;
  }
  const left = Math.max(0, Math.ceil((quickConnectEnds - Date.now()) / 1000));
  $("quick-connect-expiry").textContent = tr("New code in {time}", {
    time: `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`,
  });
}

async function pollQuickConnect() {
  if (quickConnectPolling) return;
  quickConnectPolling = true;
  try {
    while ($("login-dialog").open) {
      try {
        const response = await fetch("/session/quick-connect", { headers: { Accept: "application/json" } });
        const result = response.ok ? await response.json() : {};
        if (result.csrf) {
          csrf = result.csrf;
          try {
            await connect();
            return;
          } catch (error) {
            // Signed in, but the page failed to start: say why, and try again at the poll's pace.
            if (session?.signal.aborted) return;
            $("login-error").textContent = error.message;
            showLogin();
          }
        }
        if (result.code) {
          $("quick-connect-code").textContent = `${result.code.slice(0, 3)} ${result.code.slice(3)}`;
          quickConnectEnds = Date.now() + result.seconds * 1000;
          showQuickConnectTime();
        }
      } catch {}
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
  } finally {
    quickConnectPolling = false;
  }
}

function showLogin() {
  document.documentElement.classList.remove("signing-in");
  if (!$("login-dialog").open) $("login-dialog").showModal();
  quickConnectClock ??= setInterval(showQuickConnectTime, 1000);
  pollQuickConnect();
}

function disconnect() {
  htmx.trigger($("source-form"), "htmx:abort");
  disposeHome();
  closeMenus();
  session?.abort();
  viewRequest?.abort();
  coverRequest?.abort();
  session = null;
  resetPins();
  token = "";
  for (const entry of covers.values()) entry.dispose();
  state.playback = null;
  state.currentMediaUri = null;
  state.currentRun = null;
  showQueue(null);
  for (const id of ["content", "queue", "lyrics"]) $(id).replaceChildren();
  $("app").inert = true;
  document.querySelectorAll("dialog[open]").forEach((dialog) => dialog.close());
  showLogin();
}

async function connect() {
  const rendered = initialPage && $("content").dataset.rendered === "true";
  session?.abort();
  session = new AbortController();
  await login();
  watchConnect(session.signal);
  watchRooms(session.signal);
  const [configured, appearance] = await Promise.all([
    api("/sources"),
    rendered ? initialAppearance : api("/appearance"),
  ]);
  applyAppearance(appearance);
  watchOutputs(session.signal);
  watchVisualizer(session.signal);
  $("token").value = "";
  $("login-error").textContent = "";
  $("login-dialog").close();
  $("app").inert = false;
  updateSources(configured);
  // The first run starts at the source list.
  if (!configured.sources.length) openWelcome();
  const shown = rendered && $("content").querySelector("[data-page]");
  const initial = initialPage;
  initialPage = false;
  if (shown) {
    state.source = $("content").dataset.source;
    state.selectedLibrary = $("content").dataset.folder || null;
    showPage(shown.dataset);
  } else if (initial) navigate("Home");
  stream(
    // The stream follows the page shown when it connects, then the pages it reads; it starts
    // before the page loads, so it hears what commits meanwhile.
    () => `/events${opened ? `?${new URLSearchParams({ page: JSON.stringify(opened) })}` : ""}`,
    (value) => {
      if (value.stream) state.stream = value.stream;
      if (Object.hasOwn(value, "playback")) showPlayback(value.playback);
      if (value.queue) showQueue(value.queue);
      if (value.source) showSourceProgress(value.source);
      if (value.lyrics) showLyrics(value.lyrics);
      if (value.japanese_dictionary) showDictionary(value.japanese_dictionary);
      if (Object.hasOwn(value, "waveform")) showWaveform(value.waveform);
      // As GTK: a save of the lyrics that play which the source refused.
      if (value.lyrics_save_failed?.media_uri === state.currentMediaUri) notice(value.lyrics_save_failed.message);
      // What a download started, queued or failed says; its card opens the downloads, as GTK's.
      const download = value.download_toast;
      if (download?.message) notice(download.message);
      if (download?.operation)
        showNotice({ ...download.operation, open: download.operation.opens_downloads ? () => openPreferences("downloads") : null });
      if (value.appearance) applyColors(value.appearance);
      if (value.pins_changed) run(refreshPins);
      if (value.found) showFound();
      if (value.plugin_notice) notice(value.plugin_notice);
      if (value.plugins_changed) pluginsChanged();
      if (value.controller_sessions_changed) run(refreshSessions);
      if (value.catalog_acquired || value.sources_changed)
        run(async () => updateSources(await api("/sources")));
      showChanged(value);
    },
    session.signal,
  );
  if (shown) await loadView(true, {}, Number(new URLSearchParams(location.search).get("offset")));
  else if (!initial) await loadView();
  void refreshContinuation();
}

async function stream(path, receive, signal) {
  let interrupted = false;
  while (!signal.aborted) {
    let retryAfter = 1500;
    try {
      state.stream = null;
      const response = await fetch(`/api${path()}`, {
        signal,
        headers: browserHeaders(),
      });
      if (response.status === 401) {
        disconnect();
        return;
      }
      if (response.status === 429)
        retryAfter = Number(response.headers.get("Retry-After")) * 1000 || 1500;
      if (!response.ok) throw new Error(tr("Could not receive live updates"));
      leavingPage = false;
      if (interrupted) {
        state.mixSource = null;
        run(async () => {
          updateSources(await api("/sources"));
          await loadView();
        });
        interrupted = false;
      }
      const reader = response.body.getReader(),
        decoder = new TextDecoder();
      let buffer = "";
      while (!signal.aborted) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        let end;
        while ((end = buffer.indexOf("\n\n")) >= 0) {
          const event = buffer.slice(0, end);
          buffer = buffer.slice(end + 2);
          const data = event
            .split("\n")
            .filter((line) => line.startsWith("data:"))
            .map((line) => line.slice(5).trimStart())
            .join("\n");
          if (data) receive(JSON.parse(data));
        }
      }
      interrupted = true;
    } catch (error) {
      if (signal.aborted) return;
      if (!interrupted && !leavingPage)
        notice(tr("Connection lost. Reconnecting..."));
      interrupted = true;
    }
    if (!signal.aborted)
      await new Promise((resolve) => {
        const timer = setTimeout(done, retryAfter);
        function done() {
          clearTimeout(timer);
          signal.removeEventListener("abort", done);
          resolve();
        }
        signal.addEventListener("abort", done, { once: true });
      });
  }
}

function init() {
  // Firefox can reject the old stream before the replacement page is ready.
  window.addEventListener("beforeunload", () => {
    leavingPage = true;
  });
  window.addEventListener("pageshow", () => {
    leavingPage = false;
  });
  document.addEventListener("submit", (event) => {
    if (event.target.matches("[data-enhanced-form]")) event.preventDefault();
  });
  htmx.config.allowEval = false;
  htmx.config.allowScriptTags = false;
  htmx.config.historyCacheSize = 0;
  document.addEventListener("htmx:configRequest", (event) => {
    Object.assign(event.detail.headers, browserHeaders());
  });
  document.addEventListener("htmx:responseError", (event) => {
    if (event.detail.xhr.status === 401) disconnect();
  });
  if (location.hash)
    history.replaceState(null, "", location.pathname + location.search);
  $("login-form").addEventListener("submit", async (event) => {
    event.preventDefault();
    token = $("token").value.trim();
    // A form a password manager or the browser submits names no button.
    const button = $("login-form").querySelector('button[type="submit"]');
    button.disabled = true;
    try {
      await connect();
    } catch (error) {
      $("login-error").textContent = error.message;
    } finally {
      button.disabled = false;
    }
  });
  $("login-dialog").addEventListener("cancel", (event) =>
    event.preventDefault(),
  );
  const expiry = $("quick-connect-expiry").dataset.seconds;
  if (expiry) {
    quickConnectEnds = Date.now() + Number(expiry) * 1000;
    showQuickConnectTime();
  }
  $("disconnect").addEventListener("click", () => {
    if (confirm(tr("Disconnect from Rufin?")))
      run(async () => {
        const response = await fetch("/session/logout", {
          method: "POST",
          body: new URLSearchParams({ csrf }),
        });
        if (!response.ok && response.status !== 401)
          throw new Error(
            tr("Request failed ({status})", { status: response.status }),
          );
        csrf = "";
        disconnect();
      });
  });
  $("login-dialog").close();
  if (token || csrf)
    connect().catch((error) => {
      if (!session?.signal.aborted) {
        $("login-error").textContent = error.message;
        if (token || !csrf) showLogin();
        else notice(error.message);
      }
    });
  else showLogin();
  document.documentElement.classList.add("enhanced");
  $("app").hidden = false;
}

const state = {
  source: "",
  playback: null,
  // The room this device listens in.
  room: null,
  currentMediaUri: null,
  currentRun: null,
  selectedLibrary: null,
  mixSource: null,
  stream: null,
};

export { init, api, browserHeaders, fragment, session, state };
